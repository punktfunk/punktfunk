// The VR wrappers over the C ABI: the state and its C struct, a plain session's VR calls, and on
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

    /// Each Swift field lands in the C field of its name, every value distinct: a dropped or
    /// swapped field fails here.
    func testAStateFillsItsCStructFieldByField() {
        let c = VrState(
            poseNs: 123_456_789_012, photonLatencyUs: 14_500, lensDistanceM: 0.0635,
            head: body(100, .tracked),
            eyes: VrEyes(measuredNs: 9)
        ).c
        XCTAssertEqual(c.struct_size, UInt32(MemoryLayout<PunktfunkVrState>.size))
        XCTAssertEqual(
            Int32(c.present),
            PUNKTFUNK_VR_STATE_COMPLETE | PUNKTFUNK_VR_STATE_HEAD | PUNKTFUNK_VR_STATE_EYES)
        XCTAssertEqual(c.pose_ns, 123_456_789_012)
        XCTAssertEqual(c.photon_latency_us, 14_500)
        XCTAssertEqual(c.lens_distance_m, 0.0635)
        assertBody(c.head, 100, PUNKTFUNK_VR_TRACKING_TRACKED)
        XCTAssertEqual(PunktfunkVrState.empty.present, 0)
    }

    /// Each eye's values and their time land in the C fields of their names; a value that is not
    /// there has no bit.
    func testAStateCarriesTheEyesAndTheirTime() {
        let c = VrState(
            poseNs: 1,
            eyes: VrEyes(
                measuredNs: 987_654_321_098,
                leftGaze: SIMD3(0.1, 0.2, -0.97), rightGaze: SIMD3(-0.15, 0.25, -0.96),
                leftOpenness: 0.8, rightOpenness: 0.9)
        ).c
        let (lg, rg) = c.eyes.gaze
        XCTAssertEqual([lg.0, lg.1, lg.2], [0.1, 0.2, -0.97])
        XCTAssertEqual([rg.0, rg.1, rg.2], [-0.15, 0.25, -0.96])
        XCTAssertEqual([c.eyes.openness.0, c.eyes.openness.1], [0.8, 0.9])
        XCTAssertEqual(Int32(c.eyes.valid), 0x0F)
        XCTAssertEqual(c.eyes_ns, 987_654_321_098)

        let some = VrState(poseNs: 1, eyes: VrEyes(measuredNs: 2, rightOpenness: 0.5)).c
        XCTAssertEqual(Int32(some.present), PUNKTFUNK_VR_STATE_COMPLETE | PUNKTFUNK_VR_STATE_EYES)
        XCTAssertEqual(Int32(some.eyes.valid), PUNKTFUNK_VR_EYE_RIGHT_OPENNESS)
    }

    /// All that `print`, `String(reflecting:)` and `dump` say of `value`.
    private func printed(_ value: Any) -> String {
        var said = String(reflecting: value)
        print(value, to: &said)
        dump(value, to: &said)
        return said
    }

    /// However one prints what holds a gaze, no value of it shows, nor whether an eye is closed.
    /// The values are made up.
    func testAPrintedGazeHoldsNoNumber() {
        let eyes = VrEyes(
            measuredNs: 7, leftGaze: SIMD3(0.123456, -0.234567, 0.345678),
            rightGaze: SIMD3(0.567891, 0.678912, -0.789123), leftOpenness: 0.456789)
        let state = VrState(poseNs: 1, eyes: eyes)
        let cEye = PunktfunkPsvr2Eye(
            direction: (0.123456, -0.234567, 0.345678), origin_mm: (31.456789, 2.567891, -9.678912),
            pupil_diameter_mm: 3.789123, valid: 0x0F, blink: 1, reserved: (0, 0))
        let eye = Psvr2Eye(cEye)
        let gaze = Psvr2Gaze(
            left: eye, right: eye, combinedDirection: SIMD3(0.891234, 0.912345, -0.135791),
            valid: true, timestampUs: 7)
        let cGaze = PunktfunkPsvr2Gaze(
            left: cEye, right: cEye, combined_direction: (0.891234, 0.912345, -0.135791),
            timestamp_us: 7, combined_valid: 1, valid: 1, reserved: (0, 0))
        let holders: [Any] = [eyes, state, eye, gaze, state.c, state.c.eyes, cEye, cGaze]
        let hidden = [
            "123456", "234567", "345678", "456789", "567891", "678912", "789123", "891234",
            "912345", "135791",
        ]
        for holder in holders {
            let said = printed(holder)
            for digits in hidden {
                XCTAssertFalse(said.contains(digits), "\(type(of: holder)): \(digits)")
            }
        }
        var (cOpen, cOpenGaze, openGaze) = (cEye, cGaze, gaze)
        cOpen.blink = 0
        cOpenGaze.left.blink = 0
        openGaze.left = Psvr2Eye(cOpen)
        XCTAssertEqual(openGaze.left.blink, false)
        let closedAndOpen: [(Any, Any)] = [
            (cEye, cOpen), (eye, openGaze.left), (cGaze, cOpenGaze), (gaze, openGaze),
        ]
        for (closed, open) in closedAndOpen {
            XCTAssertEqual(printed(closed), printed(open), "\(type(of: closed))")
        }
        XCTAssertEqual("\(eyes)", "VrEyes(valid: 7, measuredNs: 7)")
        XCTAssertTrue("\(gaze)".contains(#"has: ["direction", "originMM", "pupilDiameterMM", "blink"]"#))
    }

    /// The render pose reads each C field into the Swift field of its name.
    func testTheRenderPoseReadsItsCStruct() {
        var t = PunktfunkVrRenderPose()
        t.predicted_ns = 987_654_321
        t.position = (1, 2, 3)
        t.orientation = (4, 5, 6, 7)
        t.range = UInt8(PUNKTFUNK_VR_RANGE_PQ)
        t.gaze_wanted = 1
        let r = VrRenderPose(t)
        XCTAssertEqual(r.predictedNs, 987_654_321)
        XCTAssertEqual(r.position, SIMD3(1, 2, 3))
        XCTAssertEqual(r.orientation, simd_quatf(ix: 5, iy: 6, iz: 7, r: 4))
        XCTAssertTrue(r.pq && r.gazeWanted)
        t.range = UInt8(PUNKTFUNK_VR_RANGE_SDR)
        XCTAssertFalse(VrRenderPose(t).pq)
        t.gaze_wanted = 0
        XCTAssertFalse(VrRenderPose(t).gazeWanted)
    }

    func testSilenceNamesItsHandAndNothingElse() {
        XCTAssertEqual(
            SenseHand.allCases.map { Int32($0.rawValue) }, [PUNKTFUNK_VR_HAND_LEFT, PUNKTFUNK_VR_HAND_RIGHT])
        let o = PunktfunkVrOutput.silence(.right)
        XCTAssertEqual(o.struct_size, UInt32(MemoryLayout<PunktfunkVrOutput>.size))
        XCTAssertEqual([o.hand, o.trigger_effect.0], [1, 0])
        XCTAssertEqual(o.amplitude, 0)
    }

    /// The demo host offers no VR: a connect that describes a headset runs plain, and each VR
    /// call says so.
    func testAPlainSessionAnswersNoVr() throws {
        let host = try XCTUnwrap(DemoHost(titles: [:]))
        defer { host.stop() }
        let headset = VrHeadset(
            leftProjection: SIMD4(-1.2, 1, -1.1, 1.1), rightProjection: SIMD4(-1, 1.2, -1.1, 1.1),
            leftEyeOffset: SIMD3(-0.032, 0, 0), rightEyeOffset: SIMD3(0.032, 0, 0),
            refreshMilliHz: [90_000, 120_000])
        let connection = try PunktfunkConnection(
            host: "127.0.0.1", port: host.port, width: 1280, height: 720, refreshHz: 60,
            pinSHA256: host.fingerprint, videoCodecs: PunktfunkConnection.codecH264,
            vrHeadset: headset)
        defer { connection.close() }
        XCTAssertNil(connection.vrEyeSize)
        XCTAssertNil(connection.renderPose(frameIndex: 0))
        XCTAssertFalse(connection.sendVrState(VrState(poseNs: 1, head: body(0, .tracked)).c))
        XCTAssertNil(try connection.nextVrOutput(timeoutMs: 10))
        connection.close()
        XCTAssertThrowsError(try connection.nextVrOutput(timeoutMs: 10))
        XCTAssertNil(connection.renderPose(frameIndex: 0))
    }

    func testTheHeadsetFillsTheConnectOptions() {
        let headset = VrHeadset(
            leftProjection: SIMD4(-1.2, 1, -1.1, 1.1), rightProjection: SIMD4(-1, 1.2, -1.1, 1.1),
            leftEyeOffset: SIMD3(-0.032, 0, 0), rightEyeOffset: SIMD3(0.032, 0, 0),
            refreshMilliHz: [90_000, 120_000], peakOverSdrWhite: 4, gaze: true, strongestShape: SIMD2(0.8, 1))
        var o = PunktfunkConnectOpts()
        headset.apply(to: &o)
        XCTAssertEqual(o.vr_strongest_shape.0, 0.8)
        XCTAssertEqual(o.vr_strongest_shape.1, 1)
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
        records(try fixture("still-desk.hallrec"))
    }

    static func fixture(_ name: String) throws -> Data {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent() // PunktfunkKitTests
            .deletingLastPathComponent() // Tests
            .deletingLastPathComponent() // apple
            .deletingLastPathComponent() // clients
            .deletingLastPathComponent() // repo
            .appendingPathComponent("crates/client/pf-psvr2/tests/fixtures/\(name)")
        return try Data(contentsOf: url)
    }

    /// The records of a file in the format of `pf_psvr2::recording`.
    static func records(_ file: Data) -> [(stream: UInt8, ns: Int64, data: Data)] {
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
        XCTAssertEqual((0...31).map { Psvr2Reports.brightnessRequest(level: $0).last }, (0...31).map { UInt8($0) })
        XCTAssertEqual(
            Psvr2Reports.cameraModeRequest(.off),
            Data([0x0B, 0, 1, 0, 8, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]))
    }
    #endif
}
