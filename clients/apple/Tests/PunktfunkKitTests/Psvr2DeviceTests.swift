// Psvr2Device without a headset: the closed request list, the read gate, the gaze re-arm clock.
// `PUNKTFUNK_PSVR2_SECONDS=60 swift test --filter Psvr2DeviceTests` also reads a plugged-in
// headset for that long and prints what arrived.

#if os(macOS)

import IOKit
import IOUSBHost
import XCTest
@testable import PunktfunkKit

final class Psvr2DeviceTests: XCTestCase {
    private let gazeOn: [UInt8] = [0x0C, 0, 1, 0, 0, 0, 0, 0]

    private func fields(_ r: IOUSBDeviceRequest) -> [Int] {
        [Int(r.bmRequestType), Int(r.bRequest), Int(r.wValue), Int(r.wIndex), Int(r.wLength)]
    }

    func testRequestTable() throws {
        let brightness: [UInt8] = [0x12, 0, 1, 0, 1, 0, 0, 0, 31]
        let camera: [UInt8] = [0x0B, 0, 1, 0, 8, 0, 0, 0, 1, 0, 0, 0, 4, 0, 0, 0]
        let rows: [(Psvr2Request, [Int], [UInt8])] = [
            (.gazeStream(packet: gazeOn), [0x42, 0x09, 0x0C, 0, 8], gazeOn),
            (.brightness(packet: brightness), [0x42, 0x09, 0x12, 0, 9], brightness),
            (.cameraMode(packet: camera), [0x42, 0x09, 0x0B, 0, 16], camera),
            (.lensCalibration, [0xC2, 0x01, 0x8F, 0, 264], [UInt8](repeating: 0, count: 264)),
        ]
        for (request, setup, data) in rows {
            let t = try request.transfer()
            XCTAssertEqual(fields(t.setup), setup, "\(request)")
            XCTAssertEqual(t.data, data, "\(request)")
        }
    }

    func testOnlyTheLensCalibrationIsAGet() throws {
        let all: [Psvr2Request] = [
            .gazeStream(packet: gazeOn), .brightness(packet: [0x12, 0, 1, 0, 0, 0, 0, 0]),
            .cameraMode(packet: [0x0B, 0, 1, 0, 0, 0, 0, 0]), .lensCalibration,
        ]
        XCTAssertEqual(Set(all.map(\.report)), [0x0C, 0x12, 0x0B, 0x8F])
        let gets = try all.filter { try $0.transfer().setup.bmRequestType & 0x80 != 0 }
        XCTAssertEqual(gets, [.lensCalibration])
    }

    func testPacketMustMatchItsRequest() {
        let bad: [(Psvr2Request, String)] = [
            (.gazeStream(packet: [0x80, 0, 1, 0, 0, 0, 0, 0]), "report 0x80 in a 0xc request"),
            (.brightness(packet: gazeOn), "report 0xc in a 0x12 request"),
            (.brightness(packet: [0x12, 0, 1, 0, 2, 0, 0, 0, 31]), "length field 2 for 1 payload bytes"),
            (.cameraMode(packet: [0x0B, 0, 1]), "length 3, not 8 to 512"),
            (.cameraMode(packet: [0x0B, 0, 1, 0] + [0xF8, 1, 0, 0] + [UInt8](repeating: 0, count: 505)),
             "length 513, not 8 to 512"),
        ]
        for (request, why) in bad {
            XCTAssertThrowsError(try request.transfer()) { error in
                XCTAssertEqual(error as? Psvr2Error, .badPacket(why))
            }
        }
    }

    func testPoseAndGazeStartAtTheFirstMotionReport() {
        var gate = Psvr2ReadGate()
        XCTAssertEqual(gate.completed(.motion, status: kIOReturnSuccess, count: 0, capacity: 1024),
                       .deliver(count: 0, startOthers: false), "an empty read holds no motion sample")
        XCTAssertEqual(gate.completed(.motion, status: kIOReturnSuccess, count: 128, capacity: 1024),
                       .deliver(count: 128, startOthers: true))
        XCTAssertEqual(gate.completed(.motion, status: kIOReturnSuccess, count: 128, capacity: 1024),
                       .deliver(count: 128, startOthers: false))
        XCTAssertEqual(gate.completed(.pose, status: kIOReturnSuccess, count: 512, capacity: 1024),
                       .deliver(count: 512, startOthers: false))
    }

    func testAnErrorEndsOnceAndNothingFollows() {
        var gate = Psvr2ReadGate()
        guard case .fail = gate.completed(.pose, status: kIOReturnAborted, count: 0, capacity: 1024) else {
            return XCTFail("an aborted read must end the session")
        }
        XCTAssertTrue(gate.end())
        XCTAssertFalse(gate.end())
        XCTAssertEqual(gate.completed(.motion, status: kIOReturnSuccess, count: 64, capacity: 1024), .drop)
        XCTAssertEqual(gate.completed(.gaze, status: kIOReturnAborted, count: 0, capacity: 1024), .drop)
    }

    func testALengthPastTheBufferIsRefused() {
        var gate = Psvr2ReadGate()
        XCTAssertEqual(gate.completed(.gaze, status: kIOReturnSuccess, count: 1025, capacity: 1024),
                       .fail(.io("read psvr2 gaze stream: 1025 bytes into 1024")))
        XCTAssertEqual(gate.completed(.gaze, status: kIOReturnSuccess, count: -1, capacity: 1024),
                       .fail(.io("read psvr2 gaze stream: -1 bytes into 1024")))
    }

    func testGazeRearmAfterHalfASecondOfSilence() {
        let ms: UInt64 = 1_000_000
        var rearm = Psvr2GazeRearm()
        XCTAssertNil(rearm.due(at: 10_000 * ms), "not wanted yet")
        rearm.want(gazeOn, at: 1000 * ms)
        XCTAssertNil(rearm.due(at: 1499 * ms))
        rearm.heard(at: 1400 * ms)
        XCTAssertNil(rearm.due(at: 1899 * ms))
        XCTAssertEqual(rearm.due(at: 1900 * ms), gazeOn)
        XCTAssertNil(rearm.due(at: 2399 * ms), "the SET counts as heard")
        XCTAssertEqual(rearm.due(at: 2400 * ms), gazeOn)
        rearm.heard(at: 2300 * ms)
        XCTAssertNil(rearm.due(at: 2800 * ms), "an older report does not move the clock back")
    }

    func testClosedDeviceRefusesRequests() {
        let device = Psvr2Device { _ in }
        device.close()
        XCTAssertThrowsError(try device.send(.gazeStream(packet: gazeOn))) { error in
            XCTAssertEqual(error as? Psvr2Error, .notOpen)
        }
    }

    func testHardwareReadsTheHeadset() throws {
        guard let seconds = ProcessInfo.processInfo.environment["PUNKTFUNK_PSVR2_SECONDS"].flatMap(Double.init)
        else { throw XCTSkip("set PUNKTFUNK_PSVR2_SECONDS to read a plugged-in PS VR2") }

        final class Tally: @unchecked Sendable {
            let lock = NSLock()
            var count = [0, 0, 0], bytes = [0, 0, 0], first = [UInt64](repeating: 0, count: 3)
            var last = [UInt64](repeating: 0, count: 3), maxGap = [UInt64](repeating: 0, count: 3)
            var ended: Psvr2Error?

            func counts() -> [Int] { lock.withLock { count } }
        }
        /// Another session may hold the headset for a moment.
        func open(_ device: Psvr2Device, _ tally: Tally) throws {
            let busyUntil = Date() + 120
            while true {
                do {
                    return try device.open(
                        onReport: { stream, bytes, t in
                            let i = stream.rawValue
                            tally.lock.withLock {
                                if tally.count[i] == 0 { tally.first[i] = t } else {
                                    tally.maxGap[i] = max(tally.maxGap[i], t - tally.last[i])
                                }
                                tally.count[i] += 1
                                tally.bytes[i] += bytes.count
                                tally.last[i] = t
                            }
                        },
                        onEnd: { e in tally.lock.withLock { tally.ended = e } })
                } catch Psvr2Error.busy where Date() < busyUntil {
                    Thread.sleep(forTimeInterval: 5)
                }
            }
        }
        func cpu() -> Double {
            var r = rusage()
            getrusage(RUSAGE_SELF, &r)
            return Double(r.ru_utime.tv_sec + r.ru_stime.tv_sec) + Double(r.ru_utime.tv_usec + r.ru_stime.tv_usec) / 1e6
        }

        let present = expectation(description: "headset present")
        present.assertForOverFulfill = false
        let device = Psvr2Device { if $0 { present.fulfill() } }
        wait(for: [present], timeout: 2)

        let tally = Tally()
        try open(device, tally)
        let cpuStart = cpu()
        let start = Psvr2Device.now()
        XCTAssertThrowsError(try Psvr2Device { _ in }.open(onReport: { _, _, _ in }, onEnd: { _ in })) {
            XCTAssertEqual($0 as? Psvr2Error, .busy)
        }
        Thread.sleep(forTimeInterval: 1)
        let gazeBeforeSet = tally.counts()[2]
        let calibration = try device.send(.lensCalibration)
        try device.send(.gazeStream(packet: gazeOn))
        Thread.sleep(forTimeInterval: max(seconds - 1, 1))
        device.close()
        let wall = Double(Psvr2Device.now() - start) / 1e9
        let cpuPercent = (cpu() - cpuStart) / wall * 100
        let closed = tally.counts()
        Thread.sleep(forTimeInterval: 0.3)
        XCTAssertEqual(tally.counts(), closed, "no report after close")

        print(String(format: "psvr2: %.1f s, process CPU %.2f %% of one core", wall, cpuPercent))
        for stream in Psvr2Device.Stream.allCases {
            let i = stream.rawValue
            print(String(format: "psvr2 %@: %d reports, %.2f a second, largest gap %.2f ms, %d bytes",
                         "\(stream)", tally.count[i], Double(tally.count[i]) / wall,
                         Double(tally.maxGap[i]) / 1e6, tally.bytes[i]))
        }
        // A motion report is a 32-byte header and 24-byte samples (`protocol.rs`).
        let samples = Double(tally.bytes[0] - 32 * tally.count[0]) / 24
        print(String(format: "psvr2: %.0f motion samples a second; gaze reports before the SET: %d; lens calibration %d bytes, version %d",
                     samples / wall, gazeBeforeSet, calibration.count, calibration.first ?? 0))
        XCTAssertNil(tally.ended)
        XCTAssertGreaterThan(tally.count[0], 0)
        XCTAssertLessThan(tally.first[0], tally.first[1], "motion before pose")
        XCTAssertGreaterThan(tally.count[2], gazeBeforeSet, "gaze after its SET")

        let again = Tally()
        try open(device, again)
        Thread.sleep(forTimeInterval: 1)
        device.close()
        XCTAssertGreaterThan(again.counts()[0], 0, "reopen reads")
    }
}

#endif
