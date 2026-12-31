#if os(macOS)
import AppKit
#endif
import GameController
import XCTest

@testable import PunktfunkKit

/// A stream that starts under the console's launch hold hands its controllers' presses to
/// `onRingNav` (`GamepadCapture.ringOpen`), from the first one made after it took them.
@MainActor
final class GamepadCaptureNavTests: XCTestCase {
    /// GameController names this Mac's own controllers a moment after the first ask, and the
    /// manager then rebuilds `forwarded` without the tests' one.
    override func setUp() async throws {
        _ = GamepadManager.shared
        try await Task.sleep(for: .milliseconds(300))
    }

    private func discovered(_ c: GCController) -> GamepadManager.DiscoveredController {
        .init(
            id: "nav-test", name: "Pad", productCategory: "Pad", isExtended: true, kind: .xbox360,
            hasLight: false, hasHaptics: false, hasMotion: false, hasAdaptiveTriggers: false,
            batteryLevel: nil, isCharging: false, controller: c)
    }

    /// Runs `body` with a stream's capture whose pads the launch hold owns, and what it heard.
    /// A controller that is not `numbered` rests until its first press. A is down from the start
    /// when `held`.
    private func underTheHold(
        numbered: Bool, held: Bool,
        _ body: (GCExtendedGamepad, GamepadCapture, () -> [RingNav]) throws -> Void
    ) throws {
        let host = try XCTUnwrap(DemoHost(titles: ["custom:aurora": "Aurora Drift"]))
        defer { host.stop() }
        let connection = try PunktfunkConnection(
            host: "127.0.0.1", port: host.port, width: 1280, height: 720, refreshHz: 60,
            pinSHA256: host.fingerprint, videoCodecs: PunktfunkConnection.codecH264,
            launchID: "custom:aurora")
        defer { connection.close() }

        let manager = GamepadManager.shared
        let dc = discovered(GCController.withExtendedGamepad())
        let pad = try XCTUnwrap(dc.controller.extendedGamepad)
        let before = manager.forwarded
        manager.opened = numbered // a controller there from the app's start rests
        manager.count(before + [dc])
        manager.opened = true
        manager.forwarded = before + [dc]
        defer {
            manager.count(before)
            manager.forwarded = before
        }
        XCTAssertEqual(manager.padIndex(for: dc) != nil, numbered)

        if held { pad.buttonA.setValue(1) }
        let capture = GamepadCapture(connection: connection, manager: manager, side: UUID())
        var heard: [RingNav] = []
        capture.onRingNav = { nav, _ in heard.append(nav) }
        capture.ringOpen = true
        capture.start()
        defer {
            capture.stop()
            manager.forget(window: capture.side)
        }
        XCTAssertFalse(
            manager.sides.menuReads(try XCTUnwrap(manager.handle(for: dc)), side: capture.side),
            "the console's own poll does not read it")
        try body(pad, capture) { heard }
    }

    private func set(_ pad: GCExtendedGamepad, _ button: GCControllerButtonInput, _ down: Bool) {
        button.setValue(down ? 1 : 0)
        pad.valueChangedHandler?(pad, button)
        let read = expectation(description: "`BurstFold` read the pad")
        DispatchQueue.main.async { read.fulfill() }
        wait(for: [read], timeout: 5)
    }

    /// The A that launched the game is still down as the stream takes the controller: it is no
    /// press. The next A is one, and so is B.
    func testAPressHeldFromTheLaunchIsNoPressAndTheNextOneIs() throws {
        try underTheHold(numbered: true, held: true) { pad, capture, heard in
            XCTAssertEqual(heard(), [])
            set(pad, pad.buttonA, false)
            XCTAssertEqual(heard(), [])
            set(pad, pad.buttonA, true)
            XCTAssertEqual(heard(), [.confirm])
            set(pad, pad.buttonA, false)
            set(pad, pad.buttonB, true)
            XCTAssertEqual(heard(), [.confirm, .back])
            capture.ringOpen = false
            set(pad, pad.buttonB, false)
            set(pad, pad.buttonA, true)
            XCTAssertEqual(heard(), [.confirm, .back], "the hold is over: the press is the game's")
        }
    }

    /// The shoulders turn the menu's tabs.
    func testTheShouldersTurnTheTabs() throws {
        try underTheHold(numbered: true, held: false) { pad, _, heard in
            set(pad, pad.leftShoulder, true)
            set(pad, pad.leftShoulder, false)
            set(pad, pad.rightShoulder, true)
            XCTAssertEqual(heard(), [.previousTab, .nextTab])
        }
    }

    /// A is down as the capture's window comes back to the front: it is no press there either.
    func testAPressHeldAsTheWindowComesBackIsNoPress() throws {
        try underTheHold(numbered: true, held: false) { pad, capture, heard in
            let manager = GamepadManager.shared
            let other = UUID()
            manager.place(window: other, .one(other))
            defer { manager.forget(window: other) }
            manager.bringToFront(side: other)
            pad.buttonA.setValue(1)
            manager.bringToFront(side: capture.side)
            XCTAssertEqual(heard(), [])
            set(pad, pad.buttonA, false)
            set(pad, pad.buttonA, true)
            XCTAssertEqual(heard(), [.confirm])
        }
    }

    #if os(macOS)
    /// A is down as the app comes back to the front: no press either.
    func testAPressHeldAsTheAppComesBackIsNoPress() throws {
        try underTheHold(numbered: true, held: false) { pad, _, heard in
            NotificationCenter.default.post(name: NSApplication.willResignActiveNotification, object: nil)
            pad.buttonA.setValue(1)
            NotificationCenter.default.post(name: NSApplication.didBecomeActiveNotification, object: nil)
            XCTAssertEqual(heard(), [])
            set(pad, pad.buttonA, false)
            set(pad, pad.buttonA, true)
            XCTAssertEqual(heard(), [.confirm])
        }
    }

    /// A stream that starts behind a system alert reads no controller until the app is active: the A that
    /// was down before the alert would stay down on the host.
    func testAStreamThatStartsWhileTheAppIsNotActiveReadsNoPad() throws {
        NotificationCenter.default.post(name: NSApplication.willResignActiveNotification, object: nil)
        defer { NotificationCenter.default.post(name: NSApplication.didBecomeActiveNotification, object: nil) }
        try underTheHold(numbered: true, held: true) { pad, _, heard in
            let manager = GamepadManager.shared
            let handle = try XCTUnwrap(manager.forwarded.last.flatMap(manager.handle(for:)))
            XCTAssertNil(manager.pressedAt[handle])
            set(pad, pad.buttonB, true)
            XCTAssertEqual(heard(), [])
            NotificationCenter.default.post(name: NSApplication.didBecomeActiveNotification, object: nil)
            XCTAssertNotNil(manager.pressedAt[handle])
        }
    }
    #endif

    /// A map open over the hold turns away every controller but the one it is open for, until
    /// that one leaves.
    func testAMapOverTheHoldTurnsOtherControllersAway() throws {
        try underTheHold(numbered: true, held: false) { _, _, _ in
            let manager = GamepadManager.shared
            let handle = try XCTUnwrap(manager.forwarded.last.flatMap(manager.handle(for:)))
            let board = manager.board
            let index = try XCTUnwrap(board.index(handle))
            let left = handle + 1
            for (who, press, ignored) in [
                (ConsoleBridge.MapWho.none, index, false), (.keyboard, index, true),
                (.pad(handle), index, false), (.pad(handle), index + 1, true),
                (.pad(left), index, false),
            ] {
                XCTAssertEqual(who.ignores(press: press, on: board), ignored, "\(who) \(press)")
            }
        }
    }

    /// The press that wakes a resting controller acts, once.
    func testThePressThatWakesARestingControllerActs() throws {
        try underTheHold(numbered: false, held: false) { pad, _, heard in
            set(pad, pad.buttonA, true)
            XCTAssertEqual(heard(), [.confirm])
        }
    }
}
