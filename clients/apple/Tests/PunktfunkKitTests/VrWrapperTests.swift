// The VR wrappers over the C ABI: the pose and its C struct, a plain session's VR calls, and on
// macOS the PS VR2 tracker fed the headset captured in `pf-psvr2`'s fixture.

import PunktfunkCore
import XCTest
import simd
@testable import PunktfunkKit

final class VrWrapperTests: XCTestCase {
    private func body(_ seed: Float, _ tracking: VrBody.Tracking) -> VrBody {
        VrBody(
            position: SIMD3(seed, seed + 0.1, seed + 0.2),
            orientation: simd_quatf(ix: seed + 0.4, iy: seed + 0.5, iz: seed + 0.6, r: seed + 0.3),
            linearVelocity: SIMD3(seed + 0.7, seed + 0.8, seed + 0.9),
            angularVelocity: SIMD3(seed + 1.0, seed + 1.1, seed + 1.2), tracking: tracking)
    }

    private func controller(_ seed: Float, battery: UInt8?) -> VrController {
        VrController(
            pose: body(seed, .rotationOnly), buttons: UInt32(PUNKTFUNK_VR_BUTTON_A),
            touches: UInt32(PUNKTFUNK_VR_BUTTON_B), stick: SIMD2(seed + 2, seed + 2.1),
            trigger: seed + 2.2, grip: seed + 2.3, triggerProximity: seed + 2.4,
            gripProximity: seed + 2.5, battery: battery, charging: true)
    }

    /// Every field distinct: a field the C mapping drops or swaps fails the round trip.
    func testAPoseRoundTripsThroughItsCStruct() {
        let pose = VrPose(
            sampleNs: 123_456_789_012, photonLatencyUs: 14_500, lensDistanceM: 0.0635,
            head: body(10, .tracked), left: controller(20, battery: 55),
            right: controller(30, battery: nil),
            eyes: VrEyes(leftGaze: SIMD3(0.1, 0.2, -0.97), rightOpenness: 0.9))
        let c = pose.c
        XCTAssertEqual(c.struct_size, UInt32(MemoryLayout<PunktfunkVrPose>.size))
        XCTAssertEqual(Int32(c.present), 0x0F)
        XCTAssertEqual(c.head.orientation.0, pose.head?.orientation.real, "the C quaternion is w first")
        XCTAssertEqual(VrPose(c), pose)

        let headOnly = VrPose(sampleNs: 1, head: body(1, .outOfRange))
        XCTAssertEqual(VrPose(headOnly.c), headOnly)
        var full = controller(5, battery: 230)
        XCTAssertEqual(full.c.battery, 100, "a charge past 100 crosses as 100")
        full.battery = nil
        XCTAssertEqual(Int32(full.c.battery), PUNKTFUNK_VR_BATTERY_UNKNOWN)
    }

    /// The demo host offers no VR: a connect that describes a headset runs plain, and each VR
    /// call says so.
    func testAPlainSessionAnswersNoVr() throws {
        let host = try XCTUnwrap(DemoHost(titles: [:]))
        defer { host.stop() }
        let headset = VrHeadset(
            leftProjection: SIMD4(-1.2, 1, -1.1, 1.1), rightProjection: SIMD4(-1, 1.2, -1.1, 1.1),
            leftEyeOffset: SIMD3(-0.032, 0, 0), rightEyeOffset: SIMD3(0.032, 0, 0),
            refreshMilliHz: [90_000, 120_000], leftController: true, rightController: true)
        let connection = try PunktfunkConnection(
            host: "127.0.0.1", port: host.port, width: 1280, height: 720, refreshHz: 60,
            pinSHA256: host.fingerprint, videoCodecs: PunktfunkConnection.codecH264,
            vrHeadset: headset)
        defer { connection.close() }
        XCTAssertNil(connection.vrEyeSize)
        XCTAssertNil(connection.renderPose(frameIndex: 0))
        XCTAssertFalse(connection.sendVrPose(VrPose(sampleNs: 1, head: body(0, .tracked))))
        XCTAssertNil(try connection.nextHapticPulse(timeoutMs: 10))
        connection.close()
        XCTAssertThrowsError(try connection.nextHapticPulse(timeoutMs: 10))
    }

    func testTheHeadsetFillsTheConnectOptions() {
        let headset = VrHeadset(
            leftProjection: SIMD4(-1.2, 1, -1.1, 1.1), rightProjection: SIMD4(-1, 1.2, -1.1, 1.1),
            leftEyeOffset: SIMD3(-0.032, 0, 0), rightEyeOffset: SIMD3(0.032, 0, 0),
            refreshMilliHz: [90_000, 120_000], peakOverSdrWhite: 4, gaze: true)
        var o = PunktfunkConnectOpts()
        headset.apply(to: &o)
        XCTAssertEqual(o.vr_headset, 1)
        XCTAssertEqual(Int32(o.vr_devices), PUNKTFUNK_VR_GAZE)
        XCTAssertEqual(o.vr_projection.4, -1)
        XCTAssertEqual(o.vr_eye_offset.3, 0.032)
        XCTAssertEqual(o.vr_refresh_mhz.1, 120_000)
        XCTAssertEqual(o.vr_refresh_mhz.2, 0)
        XCTAssertEqual(o.vr_peak_over_sdr_white, 4)
    }

    #if os(macOS)
    /// `crates/client/pf-psvr2/tests/fixtures/still-desk.hallrec`: stream, arrival, bytes.
    private func still() throws -> [(stream: UInt8, ns: Int64, data: Data)] {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent() // PunktfunkKitTests
            .deletingLastPathComponent() // Tests
            .deletingLastPathComponent() // apple
            .deletingLastPathComponent() // clients
            .deletingLastPathComponent() // repo
            .appendingPathComponent("crates/client/pf-psvr2/tests/fixtures/still-desk.hallrec")
        let file = try Data(contentsOf: url)
        XCTAssertEqual(file.prefix(8), Data("HALLREC\0".utf8))
        func int<T: FixedWidthInteger>(_ at: Int, _: T.Type) -> T {
            file.subdata(in: at..<at + MemoryLayout<T>.size)
                .withUnsafeBytes { T(littleEndian: $0.loadUnaligned(as: T.self)) }
        }
        var records: [(UInt8, Int64, Data)] = []
        var at = 20
        while at < file.count {
            let len = Int(int(at + 9, UInt32.self))
            let start = file.startIndex + at + 13
            records.append((file[file.startIndex + at], Int64(int(at + 1, UInt64.self)),
                            file.subdata(in: start..<start + len)))
            at += 13 + len
        }
        return records
    }

    /// Fed the captured reports, the tracker answers with a predicted unit pose; past half a
    /// second without reports it answers none.
    func testTheTrackerAnswersFromTheCapturedHeadset() throws {
        let tracker = try XCTUnwrap(Psvr2Tracker())
        var last: Int64 = 0
        var status: Psvr2Status?
        for (stream, ns, data) in try still() {
            switch stream {
            case 1: status = try tracker.feedMotion(data, arrivalNs: ns)
            case 2: try tracker.feedPose(data, arrivalNs: ns)
            default: continue
            }
            last = ns
        }
        XCTAssertEqual(status, Psvr2Status(displayLink: 1, worn: false, functionButton: false, ipdMM: 59))
        let pose = try XCTUnwrap(tracker.pose(at: last + 20_000_000))
        XCTAssertTrue(pose.predicted)
        XCTAssertEqual(simd_length(pose.orientation.vector), 1, accuracy: 1e-3)
        XCTAssertNotNil(pose.angularVelocity)
        XCTAssertNil(tracker.pose(at: last + 600_000_000))
        XCTAssertThrowsError(try tracker.feedPose(Data(count: 100), arrivalNs: last)) {
            XCTAssertEqual($0 as? Psvr2Refusal, .parse)
        }
    }

    func testTheGazeParserReadsTheCapturedReport() throws {
        let report = try XCTUnwrap(try still().first { $0.stream == 5 }).data
        let gaze = try XCTUnwrap(Psvr2Reports.parseGaze(report))
        XCTAssertNil(gaze.left.direction, "no eye in the fixture is valid")
        XCTAssertFalse(gaze.valid)
        XCTAssertNil(Psvr2Reports.parseGaze(report.prefix(327)))
    }

    /// A synthetic version-4 block: the left eye's raw angle of 2° comes back as its cosine.
    func testTheCalibrationParserReadsASyntheticBlock() throws {
        var block = Data(count: Int(PUNKTFUNK_PSVR2_DISTORTION_BLOCK_SIZE))
        block[0] = 4
        let raw: [Float] = [0.5, -0.25, 0.75, 0.125, 2, -3, 0.1, 0]
        for (i, v) in raw.enumerated() {
            withUnsafeBytes(of: v.bitPattern.littleEndian) {
                block.replaceSubrange(8 + i * 4..<12 + i * 4, with: $0)
            }
        }
        let d = try XCTUnwrap(Psvr2Reports.parseDistortion(block))
        XCTAssertEqual(d.version, 4)
        XCTAssertEqual(d.params[4], cos(-2 * Float.pi / 180), accuracy: 1e-6)
        block[0] = 3
        XCTAssertEqual(Psvr2Reports.parseDistortion(block)?.params[4], 1, "the fallback")
        XCTAssertNil(Psvr2Reports.parseDistortion(block.prefix(39)))
    }

    func testTheRequestsAreTheKnownBytes() {
        XCTAssertEqual(Psvr2Reports.gazeStreamRequest(), Data([0x0C, 0, 1, 0, 0, 0, 0, 0]))
        XCTAssertEqual(Psvr2Reports.brightnessRequest(1), Data([0x12, 0, 1, 0, 1, 0, 0, 0, 31]))
        XCTAssertEqual(
            Psvr2Reports.cameraModeRequest(.off),
            Data([0x0B, 0, 1, 0, 8, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]))
    }
    #endif
}
