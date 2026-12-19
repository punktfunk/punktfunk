// The VR wrappers over the C ABI: the pose and its C struct, a plain session's VR calls, and on
// macOS the PS VR2 tracker fed the headset captured in `pf-psvr2`'s fixture.

import PunktfunkCore
import XCTest
import simd
@testable import PunktfunkKit

final class VrWrapperTests: XCTestCase {
    private func body(_ s: Float, _ tracking: VrBody.Tracking) -> VrBody {
        VrBody(
            position: SIMD3(s + 1, s + 2, s + 3),
            orientation: simd_quatf(ix: s + 5, iy: s + 6, iz: s + 7, r: s + 4),
            linearVelocity: SIMD3(s + 8, s + 9, s + 10),
            angularVelocity: SIMD3(s + 11, s + 12, s + 13), tracking: tracking)
    }

    private func controller(_ s: Float, battery: UInt8?, charging: Bool) -> VrController {
        VrController(
            pose: body(s, .rotationOnly), buttons: UInt32(PUNKTFUNK_VR_BUTTON_A),
            touches: UInt32(PUNKTFUNK_VR_BUTTON_B), stick: SIMD2(s + 14, s + 15),
            trigger: s + 16, grip: s + 17, triggerProximity: s + 18,
            gripProximity: s + 19, battery: battery, charging: charging)
    }

    private func assertBody(
        _ c: PunktfunkVrBody, _ s: Float, _ tracking: Int32, line: UInt = #line
    ) {
        XCTAssertEqual([c.position.0, c.position.1, c.position.2], [s + 1, s + 2, s + 3], line: line)
        let q = c.orientation
        XCTAssertEqual([q.0, q.1, q.2, q.3], [s + 4, s + 5, s + 6, s + 7], "w first", line: line)
        let v = c.linear_velocity, w = c.angular_velocity
        XCTAssertEqual([v.0, v.1, v.2], [s + 8, s + 9, s + 10], line: line)
        XCTAssertEqual([w.0, w.1, w.2], [s + 11, s + 12, s + 13], line: line)
        XCTAssertEqual(Int32(c.tracking), tracking, line: line)
    }

    private func assertController(_ c: PunktfunkVrController, _ s: Float, line: UInt = #line) {
        assertBody(c.pose, s, PUNKTFUNK_VR_TRACKING_ROTATION_ONLY, line: line)
        XCTAssertEqual(c.buttons, UInt32(PUNKTFUNK_VR_BUTTON_A), line: line)
        XCTAssertEqual(c.touches, UInt32(PUNKTFUNK_VR_BUTTON_B), line: line)
        XCTAssertEqual([c.stick.0, c.stick.1], [s + 14, s + 15], line: line)
        XCTAssertEqual(
            [c.trigger, c.grip, c.trigger_proximity, c.grip_proximity],
            [s + 16, s + 17, s + 18, s + 19], line: line)
    }

    /// Each Swift field lands in the C field of its name, every value distinct: a dropped or
    /// swapped field fails here.
    func testAPoseFillsItsCStructFieldByField() {
        let pose = VrPose(
            sampleNs: 123_456_789_012, photonLatencyUs: 14_500, lensDistanceM: 0.0635,
            head: body(100, .tracked), left: controller(200, battery: 55, charging: true),
            right: controller(300, battery: nil, charging: false),
            eyes: VrEyes(
                leftGaze: SIMD3(0.1, 0.2, -0.97), rightGaze: SIMD3(-0.15, 0.25, -0.96),
                leftOpenness: 0.8, rightOpenness: 0.9))
        let c = pose.c
        XCTAssertEqual(c.struct_size, UInt32(MemoryLayout<PunktfunkVrPose>.size))
        XCTAssertEqual(Int32(c.present), 0x0F)
        XCTAssertEqual(c.sample_ns, 123_456_789_012)
        XCTAssertEqual(c.photon_latency_us, 14_500)
        XCTAssertEqual(c.lens_distance_m, 0.0635)
        assertBody(c.head, 100, PUNKTFUNK_VR_TRACKING_TRACKED)
        assertController(c.left, 200)
        assertController(c.right, 300)
        XCTAssertEqual(VrController(c.left), pose.left, "a controller reads back as it was written")
        XCTAssertEqual(VrController(c.right), pose.right)
        XCTAssertEqual([c.left.battery, c.left.charging], [55, 1])
        XCTAssertEqual(Int32(c.right.battery), PUNKTFUNK_VR_BATTERY_UNKNOWN)
        XCTAssertEqual(c.right.charging, 0)
        let (lg, rg) = c.eyes.gaze
        XCTAssertEqual([lg.0, lg.1, lg.2], [0.1, 0.2, -0.97])
        XCTAssertEqual([rg.0, rg.1, rg.2], [-0.15, 0.25, -0.96])
        XCTAssertEqual([c.eyes.openness.0, c.eyes.openness.1], [0.8, 0.9])
        XCTAssertEqual(Int32(c.eyes.valid), 0x0F)

        let some = VrPose(
            sampleNs: 1, right: controller(5, battery: 230, charging: true),
            eyes: VrEyes(rightOpenness: 0.5)).c
        XCTAssertEqual(Int32(some.present), PUNKTFUNK_VR_POSE_RIGHT | PUNKTFUNK_VR_POSE_EYES)
        XCTAssertEqual(some.right.battery, 100, "a charge past 100 crosses as 100")
        XCTAssertEqual(Int32(some.eyes.valid), PUNKTFUNK_VR_EYE_RIGHT_OPENNESS)
    }

    /// The render pose and the pulse read each C field into the Swift field of its name.
    func testTheRenderPoseAndThePulseReadTheirCStructs() throws {
        var t = PunktfunkVrRenderPose()
        t.predicted_ns = 987_654_321
        t.position = (1, 2, 3)
        t.orientation = (4, 5, 6, 7)
        t.range = UInt8(PUNKTFUNK_VR_RANGE_PQ)
        let r = VrRenderPose(t)
        XCTAssertEqual(r.predictedNs, 987_654_321)
        XCTAssertEqual(r.position, SIMD3(1, 2, 3))
        XCTAssertEqual(r.orientation, simd_quatf(ix: 5, iy: 6, iz: 7, r: 4))
        XCTAssertTrue(r.pq)
        t.range = UInt8(PUNKTFUNK_VR_RANGE_SDR)
        XCTAssertFalse(VrRenderPose(t).pq)

        var c = PunktfunkVrHapticPulse()
        c.hand = UInt8(PUNKTFUNK_VR_HAND_RIGHT)
        c.frequency_hz = 160
        c.amplitude = 0.25
        c.duration_s = 0.04
        let p = try XCTUnwrap(VrHapticPulse(c))
        XCTAssertEqual(p.hand, .right)
        XCTAssertEqual([p.frequencyHz, p.amplitude, p.durationS], [160, 0.25, 0.04])
        c.hand = 7
        XCTAssertNil(VrHapticPulse(c))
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
        XCTAssertNil(connection.renderPose(frameIndex: 0))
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
    static func still() throws -> [(stream: UInt8, ns: Int64, data: Data)] {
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
        for (stream, ns, data) in try Self.still() {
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
        let report = try XCTUnwrap(try Self.still().first { $0.stream == 5 }).data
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
        XCTAssertEqual(Psvr2Reports.brightnessRequest(1), Data([0x12, 0, 1, 0, 1, 0, 0, 0, 31]))
        XCTAssertNil(Psvr2Reports.brightnessRequest(.nan))
        XCTAssertEqual(
            Psvr2Reports.cameraModeRequest(.off),
            Data([0x0B, 0, 1, 0, 8, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]))
    }
    #endif
}
