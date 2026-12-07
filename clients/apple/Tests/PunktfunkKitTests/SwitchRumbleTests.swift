import XCTest

@testable import PunktfunkKit

/// The Switch rumble report check and write pacing, timed as pf-client-core's `switch_rumble`.
/// No pad involved.
final class SwitchRumbleTests: XCTestCase {
    private let tick: [UInt8] = [0x10, 0, 0, 0x51, 0x40, 0x40, 0, 0x51, 0x40, 0x40]
    private let strong: [UInt8] = [0x10, 0, 0x74, 0, 0x3D, 0x72, 0x74, 0, 0x3D, 0x72]

    func testReportTakesOnlyATenByteRumbleReport() {
        XCTAssertEqual(SwitchRumble.report(tick), tick)
        XCTAssertEqual(SwitchRumble.report(SwitchRumble.neutral), SwitchRumble.neutral)
        XCTAssertNil(SwitchRumble.report(Array(tick.prefix(9))), "short")
        XCTAssertNil(SwitchRumble.report(tick + [0]), "long")
        var subcommand = tick
        subcommand[0] = 0x01
        XCTAssertNil(SwitchRumble.report(subcommand))
        XCTAssertNil(SwitchRumble.report([0x80] + [UInt8](repeating: 0, count: 9)), "Steam")
    }

    func testSilenceIsEveryBandAtZero() {
        XCTAssertTrue(SwitchRumble.silent(SwitchRumble.neutral))
        XCTAssertFalse(SwitchRumble.silent(tick), "high band")
        XCTAssertFalse(SwitchRumble.silent(strong), "low band")
        // The low band's amplitude bit in byte 2 alone.
        XCTAssertFalse(SwitchRumble.silent([0x10, 0, 0, 0x01, 0xC0, 0x40, 0, 0x01, 0x40, 0x40]))
    }

    /// Gap, newest-wins, refresh while playing, and silence once the host goes quiet.
    func testThePacerSpacesRefreshesAndEndsRumble() {
        let t0 = ContinuousClock.now
        func at(_ ms: Int) -> ContinuousClock.Instant { t0 + .milliseconds(ms) }
        let a = tick
        let b = strong
        let neutral = SwitchRumble.neutral
        var p = SwitchRumble.Pacer(notBefore: at(30))
        XCTAssertNil(p.due(t0), "nothing taken")
        XCTAssertFalse(p.busy)
        p.take(a, now: t0)
        XCTAssertNil(p.due(at(10)), "the first waits for its start")
        p.take(b, now: at(20))
        XCTAssertEqual(p.due(at(30)), b, "newest wins")
        XCTAssertTrue(p.playing)
        XCTAssertNil(p.due(at(60)), "inside the refresh")
        XCTAssertEqual(p.due(at(70)), b, "refreshed")
        XCTAssertEqual(p.due(at(150)), b)
        XCTAssertNil(p.due(at(170)), "inside the gap")
        XCTAssertEqual(p.due(at(180)), neutral, "the host went quiet")
        XCTAssertFalse(p.playing)
        XCTAssertFalse(p.busy, "silence runs no timer")
        XCTAssertNil(p.due(at(400)), "silence is not refreshed")
        p.take(neutral, now: at(400))
        XCTAssertTrue(p.busy)
        XCTAssertEqual(p.due(at(430)), neutral, "a host stop is written")
        XCTAssertNil(p.due(at(500)))
        XCTAssertNil(p.stopWait(at(500)), "silent: nothing to stop")
        var q = SwitchRumble.Pacer()
        q.take(a, now: t0)
        XCTAssertEqual(q.due(t0), a, "no start time: at once")
        XCTAssertEqual(q.stopWait(at(10)), .milliseconds(20), "a stop keeps the gap")
        XCTAssertEqual(q.stopWait(at(40)), .zero)
    }

    /// The tick lands a 40 ms refresh before the pad's 50 ms timeout.
    func testTheTickKeepsARefreshInsideThePadTimeout() {
        XCTAssertLessThanOrEqual(
            SwitchRumble.refresh + .milliseconds(SwitchRumble.tickMs), .milliseconds(50))
    }

    #if os(macOS)
    /// SDL's `WritePacket`: id, packet number, the 8 rumble bytes, zero padding.
    func testPacketLayout() {
        let usb = SwitchProHID.packet(strong, seq: 0x13, bluetooth: false)
        XCTAssertEqual(usb.count, 64)
        XCTAssertEqual(Array(usb.prefix(10)), [0x10, 0x03] + strong[2...])
        XCTAssertTrue(usb[10...].allSatisfy { $0 == 0 })
        let bluetooth = SwitchProHID.packet(strong, seq: 5, bluetooth: true)
        XCTAssertEqual(bluetooth.count, 49)
        XCTAssertEqual(Array(bluetooth.prefix(10)), [0x10, 5] + strong[2...])
        XCTAssertTrue(bluetooth[10...].allSatisfy { $0 == 0 })
    }
    #endif
}
