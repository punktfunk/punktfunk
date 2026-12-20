// GamepadUIEnvironment.isActive is pure — table-tested exhaustively over its inputs.

import XCTest

@testable import PunktfunkKit

final class GamepadUIEnvironmentTests: XCTestCase {
    private let connected = GamepadUIEnvironment.modeWhenConnected
    private let always = GamepadUIEnvironment.modeAlways

    /// The default mode is a plain AND of the connected controller and the switch.
    func testWhenConnectedIsAPlainAnd() {
        XCTAssertTrue(
            GamepadUIEnvironment.isActive(
                gamepadConnected: true, enabledSetting: true, mode: connected,
                holdsStream: false))
        XCTAssertFalse(
            GamepadUIEnvironment.isActive(
                gamepadConnected: true, enabledSetting: false, mode: connected,
                holdsStream: false))
        XCTAssertFalse(
            GamepadUIEnvironment.isActive(
                gamepadConnected: false, enabledSetting: true, mode: connected,
                holdsStream: false))
        XCTAssertFalse(
            GamepadUIEnvironment.isActive(
                gamepadConnected: false, enabledSetting: false, mode: connected,
                holdsStream: false))
    }

    /// Always drops the controller from the decision entirely — but NOT the switch, which stays
    /// the one way back to the touch UI.
    func testAlwaysIgnoresTheControllerButNotTheSwitch() {
        XCTAssertTrue(
            GamepadUIEnvironment.isActive(
                gamepadConnected: false, enabledSetting: true, mode: always,
                holdsStream: false))
        XCTAssertTrue(
            GamepadUIEnvironment.isActive(
                gamepadConnected: true, enabledSetting: true, mode: always,
                holdsStream: false))
        XCTAssertFalse(
            GamepadUIEnvironment.isActive(
                gamepadConnected: false, enabledSetting: false, mode: always,
                holdsStream: false))
        XCTAssertFalse(
            GamepadUIEnvironment.isActive(
                gamepadConnected: true, enabledSetting: false, mode: always,
                holdsStream: false))
    }

    /// A stream takes a Steam Controller 2 from the menus, so no controller is left under the
    /// console's launch hold. The console stays until the hold lets go, if the switch is on.
    func testAHeldStreamKeepsTheConsoleWithoutAController() {
        XCTAssertTrue(
            GamepadUIEnvironment.isActive(
                gamepadConnected: false, enabledSetting: true, mode: connected, holdsStream: true))
        XCTAssertFalse(
            GamepadUIEnvironment.isActive(
                gamepadConnected: false, enabledSetting: false, mode: connected, holdsStream: true))
    }

    /// A value a newer client wrote must wait for a controller, never strand this build in a
    /// layout it has no way back out of.
    func testUnknownModeWaitsForAController() {
        XCTAssertFalse(
            GamepadUIEnvironment.isActive(
                gamepadConnected: false, enabledSetting: true, mode: "whenever-i-say-so",
                holdsStream: false))
        XCTAssertTrue(
            GamepadUIEnvironment.isActive(
                gamepadConnected: true, enabledSetting: true, mode: "whenever-i-say-so",
                holdsStream: false))
        XCTAssertFalse(
            GamepadUIEnvironment.isActive(
                gamepadConnected: false, enabledSetting: true, mode: "",
                holdsStream: false))
    }
}
