// A pad session's dial, its settings and the words for its end.

import Foundation
import PunktfunkCore
import PunktfunkShared
import XCTest

@testable import PunktfunkKit

final class PadDialTests: XCTestCase {
    private func dial(_ host: StoredHost) throws -> PunktfunkConnection {
        try PadDial.connect(
            host: host, settings: EffectiveSettings().forPadSession, gamepad: .auto,
            identity: nil, pq: nil)
    }

    /// The demo host streams to a plain dial and can't read a pad session's hello. So the pad dial
    /// fails there only because the pad-only bit went out, and a stream is never the fallback.
    func testAHostWithoutPadSessionsIsNoStream() throws {
        // For HEVC, the codec a dial that names none offers: `DemoHost` turns that dial away.
        let demo = try XCTUnwrap(punktfunk_demo_host_start(PunktfunkConnection.codecHEVC))
        defer { punktfunk_demo_host_stop(demo) }
        let port = punktfunk_demo_host_port(demo)
        var pin = [UInt8](repeating: 0, count: 32)
        _ = punktfunk_demo_host_fingerprint(demo, &pin)
        try PunktfunkConnection(
            host: "127.0.0.1", port: port, width: 1280, height: 720, refreshHz: 60,
            pinSHA256: Data(pin)
        ).close()
        XCTAssertThrowsError(
            try dial(StoredHost(
                name: "Desk", address: "127.0.0.1", port: port, pinnedSHA256: Data(pin))))
    }

    /// What the player reads when a host refuses: the update an old one needs, and a host's own
    /// words about a profile whose desktop isn't running.
    func testARefusalSaysWhy() {
        func shown(_ error: PunktfunkClientError) -> DialRecovery {
            DialRecovery.decide(
                error, wakeDelay: nil, hostName: "Desk", pinned: true, requestAccess: false,
                callerRecovers: false)
        }
        XCTAssertEqual(
            shown(.rejected(.hostNeedsUpdate)),
            .alert(L10n.dialHostReason(
                host: "Desk", reason: String(localized: L10n.rejectHostNeedsUpdate))))
        XCTAssertEqual(
            shown(.rejected(.seatUnavailable, said: "Nothing is running for Ada on this host")),
            .alert(L10n.dialHostReason(
                host: "Desk", reason: "Nothing is running for Ada on this host")))
    }

    /// Nothing trusts a host on first use for a pad session.
    func testAnUnpairedHostIsNotDialed() {
        XCTAssertThrowsError(try dial(StoredHost(name: "Desk", address: "127.0.0.1"))) { error in
            guard case PunktfunkClientError.invalidPin = error else { return XCTFail("\(error)") }
        }
    }

    /// A pad session forwards its controllers whatever the stream's setting says, and keeps no
    /// shortcut that needs a picture or a keyboard.
    func testThePadSessionsSettingsForwardAndKeepOnlyItsShortcuts() {
        var player = EffectiveSettings()
        player.gamepadForwarding = false
        let own = player.forPadSession
        XCTAssertTrue(own.gamepadForwarding)
        XCTAssertEqual(own.padLeaveTrigger, player.padLeaveTrigger)
        let acts: [Shortcuts.Action] = [.slot(.endStream), .slot(.guide), .slot(.qam)]
        for binding in own.resolvedShortcuts.bindings {
            XCTAssertEqual(binding.trigger.device, .pad)
            XCTAssertTrue(acts.contains(binding.action), binding.action.id)
        }
    }

    /// The player's own leave binding wins. One who bound none gets the default, so a device with
    /// nothing but its controllers can always leave.
    func testAControllerCanAlwaysLeave() {
        var player = EffectiveSettings()
        let defaults = player.padLeaveTrigger
        XCTAssertNotNil(defaults)
        player.shortcuts = #"{"v":1,"bindings":[]}"#
        XCTAssertNil(player.padLeaveTrigger)
        XCTAssertEqual(player.forPadSession.padLeaveTrigger, defaults)
        let own = Shortcuts.Trigger.pad(buttons: [GamepadWire.start], hold: true)
        player.shortcuts = Shortcuts(
            bindings: [.init(trigger: own, action: .slot(.endStream))]).toJSON()
        XCTAssertEqual(player.forPadSession.padLeaveTrigger, own)
    }

    /// A pad session's end names no stream. A lost connection and the host's own words read as
    /// they do for a stream.
    func testTheEndOfAPadSessionNamesNoStream() {
        let closed = L10n.dialHostReason(host: "Desk", reason: String(localized: L10n.endedClosed))
        for end in [SessionEndRoute.Message.endedByHost, .hostError, .unknown] {
            XCTAssertEqual(end.text(host: "Desk", pads: true), closed)
        }
        XCTAssertEqual(
            SessionEndRoute.Message.lost.text(host: "Desk", pads: true),
            L10n.appleEndedLost(host: "Desk"))
        let expired = SessionEndRoute.Message.rejected(.accessExpired, said: nil)
        XCTAssertEqual(expired.text(host: "Desk", pads: true), expired.text(host: "Desk"))
    }
}
