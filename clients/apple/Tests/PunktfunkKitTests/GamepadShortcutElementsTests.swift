import GameController
import XCTest

@testable import PunktfunkKit

/// A slot that forwards nothing still runs its shortcuts, so it claims the system gesture of
/// every element they read (`GamepadCapture.elements`). A button left out stays the system's and
/// its shortcut never completes; on tvOS that is the exit hold, the only controller way out.
@MainActor
final class GamepadShortcutElementsTests: XCTestCase {
    func testEveryButtonAShortcutCanReadHasAnElement() {
        let grips = GamepadCapture.grips { _ in true }
        for bit in GamepadWire.allButtons {
            XCTAssertNotNil(GamepadCapture.elements[bit] ?? grips[bit], "wire bit \(bit) has no element to claim")
        }
    }

    func testTheDefaultExitHoldClaimsItsFourButtons() {
        for client in [Shortcuts.Client.apple, .mac] {
            let engine = Shortcuts.Engine(Shortcuts.defaults(client: client).bindings, device: .pad)
            let claimed = Set(GamepadCapture.elements(for: engine.buttons))
            for alias in [GCInputLeftShoulder, GCInputRightShoulder, GCInputButtonMenu, GCInputButtonOptions] {
                XCTAssertTrue(claimed.contains(alias), "\(client): \(alias)")
            }
        }
    }

    /// A synthetic tap's presses go `tapPress` apart and lift together, last first.
    func testTapEventsSpaceThePressesAndLiftTogether() {
        let events = GamepadCapture.tapEvents([GamepadWire.guide, GamepadWire.a])
        XCTAssertEqual(events.map(\.bit), [GamepadWire.guide, GamepadWire.a, GamepadWire.a, GamepadWire.guide])
        XCTAssertEqual(events.map(\.down), [true, true, false, false])
        XCTAssertEqual(events.map(\.after), [0, 0.05, 0.1, 0.1])
    }

    /// Quick access held on a pad without that button is Guide, then A `tapPress` later. Let go
    /// inside that window, the releases wait behind A's press: A must not go down last.
    func testAHoldReleasedEarlyLiftsBehindItsOwedPress() {
        var owed = OwedPresses()
        let t0 = ContinuousClock.now
        let down = owed.push(
            [(GamepadWire.guide, true, 0), (GamepadWire.a, true, 0.05)], pad: 1, now: t0)
        XCTAssertEqual(down.map(\.bit), [GamepadWire.guide])
        let up = owed.push(
            [(GamepadWire.a, false, 0), (GamepadWire.guide, false, 0)], pad: 1,
            now: t0 + .milliseconds(10))
        XCTAssertTrue(up.isEmpty, "A's press is still owed")
        XCTAssertTrue(owed.take(dueBy: t0 + .milliseconds(40)).isEmpty)
        let sent = owed.take(dueBy: t0 + .milliseconds(50))
        XCTAssertEqual(sent.map(\.bit), [GamepadWire.a, GamepadWire.a, GamepadWire.guide])
        XCTAssertEqual(sent.map(\.down), [true, false, false])
        XCTAssertNil(owed.nextDue)
    }

    /// A flushed or closed slot is owed nothing: no press lands on a pad the host removed.
    func testAFlushDropsWhatItsPadIsOwed() {
        var owed = OwedPresses()
        let t0 = ContinuousClock.now
        _ = owed.push(GamepadCapture.tapEvents([GamepadWire.guide, GamepadWire.a]), pad: 0, now: t0)
        _ = owed.push(GamepadCapture.tapEvents([GamepadWire.guide]), pad: 1, now: t0)
        owed.drop(pad: 0)
        XCTAssertEqual(owed.take(dueBy: t0 + .seconds(1)).map(\.pad), [1])
    }

    /// The face buttons and the grips are looked up once (`GamepadCapture.named`) and still read
    /// live: the bumpers are L4/R4, the first back pair L5/R5.
    func testNamedButtonsReadThePadLive() throws {
        guard #available(macOS 14.4, iOS 17.4, tvOS 17.4, *) else { throw XCTSkip("no grip names") }
        let pad = try XCTUnwrap(GCController.withExtendedGamepad().extendedGamepad)
        let named = GamepadCapture.named(on: pad)
        XCTAssertEqual(
            Set(named.map(\.bit)),
            [GamepadWire.a, GamepadWire.b, GamepadWire.x, GamepadWire.y,
             GamepadWire.paddle1, GamepadWire.paddle2, GamepadWire.paddle3, GamepadWire.paddle4])
        XCTAssertEqual(GamepadCapture.heldButtons(pad), 0)
        pad.buttons[GCButtonElementName.leftBumper.rawValue]?.setValue(1)
        pad.buttons[GCButtonElementName.backRightButton(position: 0).rawValue]?.setValue(1)
        pad.buttonA.setValue(1)
        XCTAssertEqual(
            GamepadCapture.heldButtons(pad), GamepadWire.paddle2 | GamepadWire.paddle3 | GamepadWire.a)
        XCTAssertEqual(
            Set(named.filter(\.button.isPressed).map(\.bit)),
            [GamepadWire.paddle2, GamepadWire.paddle3, GamepadWire.a],
            "the buttons kept before the presses")
    }

    /// GameController calls once per changed element: however many calls main has queued, the
    /// pad is read once behind them, and again for the next burst.
    func testABurstOfChangesReadsThePadOnce() {
        var reads = 0
        let fold = BurstFold { reads += 1 }
        for burst in 1...2 {
            for _ in 0..<100 { fold.call() }
            XCTAssertEqual(reads, burst - 1, "behind what main has queued")
            let drained = expectation(description: "main drained")
            DispatchQueue.main.async { drained.fulfill() }
            wait(for: [drained], timeout: 1)
            XCTAssertEqual(reads, burst)
        }
    }

    /// A handler detached with a read still queued reads nothing: the pad is another's now.
    func testADroppedFoldReadsNothing() {
        var reads = 0
        var fold: BurstFold? = BurstFold { reads += 1 }
        fold?.call()
        fold = nil
        let drained = expectation(description: "main drained")
        DispatchQueue.main.async { drained.fulfill() }
        wait(for: [drained], timeout: 1)
        XCTAssertEqual(reads, 0)
    }
}
