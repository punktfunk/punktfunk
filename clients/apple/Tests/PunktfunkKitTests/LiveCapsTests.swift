// What a session follows when its stream moves between Game Mode (gamescope) and a desktop: the
// mouse model, the forwarded pointer, the Pencil's route, the clipboard wish and the window's size.
// The pure rules the stream views step, and the follower against the demo host.

import XCTest

@testable import PunktfunkKit

final class LiveCapsTests: XCTestCase {
    // MARK: Mouse

    func testTheChosenDesktopModelComesBackAfterGameMode() {
        var mouse = MouseModel(choice: .desktop, on: .gamescope)
        XCTAssertEqual(mouse.effective, .capture)
        for _ in 0..<2 {
            mouse.follow(.kwin)
            XCTAssertEqual(mouse.effective, .desktop)
            mouse.follow(.gamescope)
            XCTAssertEqual(mouse.effective, .capture)
        }
        XCTAssertEqual(mouse.choice, .desktop)
    }

    func testAToggleOnTheDesktopOutlivesGameMode() {
        var mouse = MouseModel(choice: .desktop, on: .kwin)
        XCTAssertTrue(mouse.toggle())
        XCTAssertEqual(mouse.effective, .capture)
        mouse.follow(.gamescope)
        mouse.follow(.kwin)
        XCTAssertEqual(mouse.effective, .capture)
        XCTAssertTrue(mouse.toggle())
        XCTAssertEqual(mouse.effective, .desktop)
    }

    func testAToggleInGameModeIsRefusedAndKeepsTheChoice() {
        var mouse = MouseModel(choice: .desktop, on: .gamescope)
        XCTAssertFalse(mouse.toggle())
        XCTAssertEqual(mouse.choice, .desktop)
        mouse.follow(.mutter)
        XCTAssertEqual(mouse.effective, .desktop)
    }

    // MARK: Cursor channel

    private func state(_ serial: UInt32, visible: Bool = true) -> PunktfunkConnection.CursorStateEvent {
        .init(serial: serial, visible: visible, relativeHint: false, x: 0, y: 0)
    }

    func testTheHostHearsWhoDrawsAgainAfterEachChange() {
        var channel = CursorChannel<String>()
        XCTAssertFalse(channel.tells(clientDraws: true), "a host that forwards nothing is not told")
        channel.follow(granted: true)
        XCTAssertTrue(channel.tells(clientDraws: true))
        XCTAssertFalse(channel.tells(clientDraws: true))
        channel.follow(granted: false)
        XCTAssertFalse(channel.tells(clientDraws: false))
        channel.follow(granted: true)
        XCTAssertTrue(channel.tells(clientDraws: true), "the host composites until it hears again")
        // One wake can stand for off and on: the grant reads the same and the host started over.
        channel.follow(granted: true)
        XCTAssertTrue(channel.tells(clientDraws: true))
    }

    func testAHostThatStopsForwardingTakesItsShapesAlong() {
        var channel = CursorChannel<String>()
        channel.follow(granted: true)
        XCTAssertFalse(channel.store("arrow", serial: 1))
        XCTAssertTrue(channel.note(state(1)))
        XCTAssertEqual(channel.shape(), "arrow")
        channel.follow(granted: false)
        XCTAssertNil(channel.shape())
        channel.follow(granted: true)
        XCTAssertTrue(channel.note(state(1)))
        XCTAssertNil(channel.shape(), "a new forwarder's first serial is not the old arrow")
    }

    /// The pump's last events of the old compositor reach main after the channel went off.
    func testALateEventIsNotWornWhenTheChannelComesBack() {
        var channel = CursorChannel<String>()
        channel.follow(granted: true)
        channel.follow(granted: false)
        XCTAssertFalse(channel.store("old arrow", serial: 1))
        XCTAssertFalse(channel.note(state(1)))
        channel.follow(granted: true)
        XCTAssertNil(channel.shape())
        XCTAssertTrue(channel.note(state(1)))
        XCTAssertNil(channel.shape(), "the old shape is not kept under the new serial")
        XCTAssertTrue(channel.store("new arrow", serial: 1))
        XCTAssertEqual(channel.shape(), "new arrow")
        channel.follow(granted: true)
        XCTAssertEqual(channel.shape(), "new arrow", "a change that keeps the grant keeps the shape")
    }

    func testAStateAheadOfItsBitmapKeepsTheShapeWorn() {
        var channel = CursorChannel<String>()
        channel.follow(granted: true)
        _ = channel.store("arrow", serial: 1)
        _ = channel.note(state(1))
        XCTAssertEqual(channel.shape(), "arrow")
        XCTAssertTrue(channel.note(state(2)))
        XCTAssertEqual(channel.shape(), "arrow")
        XCTAssertTrue(channel.store("beam", serial: 2))
        XCTAssertEqual(channel.shape(), "beam")
        XCTAssertTrue(channel.note(state(2, visible: false)))
        XCTAssertNil(channel.shape())
    }

    // MARK: Pencil

    private final class Touch {}

    func testAPencilContactKeepsTheRouteItBeganOn() {
        var route = PencilRoute()
        let (finger, pen, next) = (Touch(), Touch(), Touch())
        func isPen(_ t: Touch, began: Bool = false, ended: Bool = false) -> Bool {
            route.isPen(ObjectIdentifier(t), began: began, ended: ended)
        }
        XCTAssertFalse(isPen(finger, began: true))
        route.on = true
        XCTAssertFalse(isPen(finger), "a finger's contact under way stays one, so its lift arrives")
        XCTAssertFalse(isPen(finger, ended: true))
        XCTAssertTrue(isPen(pen, began: true))
        XCTAssertTrue(isPen(pen))
        route.on = false
        XCTAssertFalse(isPen(pen), "the pen's stroke ended with the host's pen")
        XCTAssertFalse(isPen(next, began: true))
    }

    // MARK: Clipboard

    func testAnUnaskedRefusalKeepsTheWish() {
        var wish = ClipboardWish()
        XCTAssertFalse(wish.answered(enabled: true), "the first yes follows the start's own announce")
        XCTAssertFalse(wish.answered(enabled: false))
        XCTAssertFalse(wish.answered(enabled: false))
        XCTAssertTrue(wish.answered(enabled: true), "the host dropped every offer it refused")
        XCTAssertFalse(wish.answered(enabled: true))
    }

    func testAPressWhileTheHostRefusesAsksAgain() {
        XCTAssertEqual(ClipboardWish.press(wished: false, shares: false), .start)
        XCTAssertEqual(ClipboardWish.press(wished: true, shares: true), .stop)
        XCTAssertEqual(ClipboardWish.press(wished: true, shares: false), .ask)
    }

    // MARK: Window size

    /// The follower asks once for a size and stays quiet when the mode moves back under it.
    /// Arriving in Game Mode asks nothing and shows no resize; the next desktop is asked again.
    @MainActor
    func testOnlyADesktopIsAskedForTheWindowsSizeAgain() async throws {
        let host = try XCTUnwrap(DemoHost(titles: [:]))
        defer { host.stop() }
        let connection = try PunktfunkConnection(
            host: "127.0.0.1", port: host.port, width: 640, height: 480, refreshHz: 30,
            pinSHA256: host.fingerprint, videoCodecs: PunktfunkConnection.codecH264)
        defer { connection.close() }
        func settles(at width: UInt32, within seconds: Double) async throws -> Bool {
            for _ in 0..<Int(seconds * 20) {
                if connection.currentMode().width == width { return true }
                try await Task.sleep(for: .milliseconds(50))
            }
            return false
        }
        let follower = MatchWindowFollower(connection: connection, enabled: true)
        var steered = 0
        follower.onResizeTarget = { _, _, _ in steered += 1 }
        follower.noteSize(widthPx: 800, heightPx: 600)
        let first = try await settles(at: 800, within: 5)
        XCTAssertTrue(first)
        connection.requestMode(width: 640, height: 480, refreshHz: 30)
        let back = try await settles(at: 640, within: 5)
        XCTAssertTrue(back)
        follower.noteSize(widthPx: 800, heightPx: 600)
        let repeated = try await settles(at: 800, within: 2)
        XCTAssertFalse(repeated, "the same ask is not sent twice")
        steered = 0
        follower.follow(.gamescope)
        follower.noteSize(widthPx: 800, heightPx: 600) // the layout a new frame size causes
        let inGameMode = try await settles(at: 800, within: 2)
        XCTAssertFalse(inGameMode, "arriving in Game Mode asks nothing")
        XCTAssertEqual(steered, 0, "no resize shows for an ask that is not sent")
        follower.follow(.kwin)
        XCTAssertEqual(steered, 1)
        let onDesktop = try await settles(at: 800, within: 5)
        XCTAssertTrue(onDesktop)
    }

    /// A mode picked by hand stays through the layout its own frames cause. The follower asks
    /// for the window again once that changes: another size, a split, or following turned on.
    @MainActor
    func testAPickedModeStaysUntilTheWindowChanges() async throws {
        let host = try XCTUnwrap(DemoHost(titles: [:]))
        defer { host.stop() }
        let connection = try PunktfunkConnection(
            host: "127.0.0.1", port: host.port, width: 800, height: 600, refreshHz: 30,
            pinSHA256: host.fingerprint, videoCodecs: PunktfunkConnection.codecH264)
        defer { connection.close() }
        func settles(at width: UInt32, within seconds: Double = 5) async throws -> Bool {
            for _ in 0..<Int(seconds * 20) {
                if connection.currentMode().width == width { return true }
                try await Task.sleep(for: .milliseconds(50))
            }
            return false
        }
        func pick() async throws {
            connection.requestMode(width: 640, height: 480, refreshHz: 30)
            let picked = try await settles(at: 640)
            XCTAssertTrue(picked)
        }
        let follower = MatchWindowFollower(connection: connection, enabled: true)
        follower.noteSize(widthPx: 800, heightPx: 600)
        try await Task.sleep(for: .milliseconds(600)) // the debounce, which finds nothing to ask
        try await pick()
        follower.noteSize(widthPx: 800, heightPx: 600)
        let undone = try await settles(at: 800, within: 2)
        XCTAssertFalse(undone, "the window did not change")

        follower.split = true
        follower.noteSize(widthPx: 800, heightPx: 600)
        let split = try await settles(at: 800)
        XCTAssertTrue(split, "a split asks for its side")

        try await pick()
        follower.setEnabled(true)
        follower.noteSize(widthPx: 800, heightPx: 600)
        let on = try await settles(at: 800)
        XCTAssertTrue(on, "following turned on asks")

        try await pick()
        follower.noteSize(widthPx: 720, heightPx: 600)
        let resized = try await settles(at: 720)
        XCTAssertTrue(resized, "a resized window asks")
    }
}
