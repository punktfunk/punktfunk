// RingMenu.tiles: which tiles the in-stream menu shows, by kind of device and by stream.

import XCTest

@testable import PunktfunkKit

final class RingMenuTests: XCTestCase {
    private func ids(
        _ tab: RingMenu.Tab, _ device: RingDevice, _ change: (inout RingMenu.Facts) -> Void = { _ in }
    ) -> [String] {
        var facts = RingMenu.Facts()
        change(&facts)
        return RingMenu.tiles(tab, on: device, facts).map(\.id)
    }

    func testStream() {
        let base = ["end_stream", "disconnect_linger", "mic", "stream_mute"]
        XCTAssertEqual(ids(.stream, .phone), base + ["sendFiles"])
        XCTAssertEqual(ids(.stream, .vision), base + ["sendFiles"])
        XCTAssertEqual(ids(.stream, .mac), base)
        XCTAssertEqual(ids(.stream, .tv), ["end_stream", "disconnect_linger", "stream_mute"])
        XCTAssertEqual(
            ids(.stream, .mac) { ($0.game, $0.split, $0.sending) = (true, true, true) },
            ["end_stream", "end_game", "disconnect_linger", "split", "mic", "stream_mute", "stopSending"])
    }

    /// Only a Mac has a window to change, and a fullscreen one cannot be minimized.
    func testView() {
        let base = ["resolution", "refresh", "stats"]
        for device in [RingDevice.phone, .vision, .tv] { XCTAssertEqual(ids(.view, device), base) }
        XCTAssertEqual(ids(.view, .mac), base + ["fullscreen", "minimize"])
        XCTAssertEqual(ids(.view, .mac) { $0.minimizes = false }, base + ["fullscreen"])
    }

    func testInput() {
        XCTAssertEqual(
            ids(.input, .phone), ["keyboard", "touch_mode", "invertScroll", "send_text", "clipboard"])
        XCTAssertEqual(
            ids(.input, .vision) { $0.capture = true },
            ["keyboard", "touch_mode", "invertScroll", "release_input", "clipboard"])
        XCTAssertEqual(ids(.input, .tv) { $0.capture = true }, ["invertScroll"])
        XCTAssertEqual(
            ids(.input, .mac) { $0.capture = true },
            ["invertScroll", "mouse_mode", "release_input", "clipboard"])
    }

    func testController() {
        let base = ["guide", "qam", "pad_mouse", "pad_type"]
        for device in [RingDevice.tv, .mac] { XCTAssertEqual(ids(.controller, device), base) }
        for device in [RingDevice.phone, .vision] {
            XCTAssertEqual(ids(.controller, device), base + ["pad"])
        }
    }

    /// The host's actions and the key combinations keep their order, and without one their tab is
    /// empty.
    func testHostAndKeys() {
        for device in RingDevice.allCases {
            XCTAssertEqual(ids(.host, device), [])
            XCTAssertEqual(ids(.keys, device), [])
            XCTAssertEqual(
                ids(.host, device) { $0.host = ["power.sleep", "power.reboot"] },
                ["host:power.sleep", "host:power.reboot"])
            XCTAssertEqual(ids(.keys, device) { $0.keys = ["s1"] }, ["shortcut:s1"])
        }
    }
}
