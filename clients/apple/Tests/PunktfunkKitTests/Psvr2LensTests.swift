// The PS VR2 lens model against Monado's own outputs, the meshes built from it, and the optics a
// VR connect describes.

#if os(macOS)
import XCTest
@testable import PunktfunkKit

final class Psvr2LensTests: XCTestCase {
    /// `DistortionCalibration::FALLBACK` in pf-psvr2, and a calibration a headset could send.
    static let fallback = SIMD8<Float>(-0.099_192_93, 0, 0.099_192_93, 0, 1, 0, 1, 0)
    static let measured = SIMD8<Float>(-0.0987, 0.0006, 0.0994, -0.0003, 0.99998, -0.0061, 0.99999, 0.0043)

    /// Rows of Halliday's `tests/fixtures/psvr2_distortion_reference.txt` at 328ce69: outputs of
    /// Monado's `psvr2_compute_distortion_asymmetric`. Calibration, eye, u, v, then r, g, b.
    static let monado: [(SIMD8<Float>, Psvr2Lens.Eye, Float, Float, [Float])] = [
        (fallback, .left, 0.5, 0.5, [0.629827619, 0.5, 0.629582822, 0.499924988, 0.629317999, 0.5]),
        (fallback, .right, 0.5, 0.5, [0.370172501, 0.5, 0.370417267, 0.499924988, 0.37068212, 0.5]),
        (fallback, .right, 0, 1, [-0.743642092, 1.79931176, -0.977486372, 2.07940722, -1.45255935, 2.64961696]),
        (measured, .left, 0.9375, 0.4375,
         [0.918910027, 0.453483671, 0.922182083, 0.45280531, 0.925826013, 0.452239305]),
        (measured, .left, 0.25, 0.75,
         [0.454908729, 0.683585465, 0.452211738, 0.685904264, 0.449200928, 0.688685238]),
        (measured, .right, 0.8125, 0.125,
         [0.691196024, 0.118086547, 0.707712233, 0.100014508, 0.727668881, 0.0784662664]),
    ]

    func testEveryChannelMatchesMonado() {
        for (cal, eye, u, v, want) in Self.monado {
            let s = Psvr2Lens.sample(cal, eye, u: u, v: v)
            let got = [s.r.x, s.r.y, s.g.x, s.g.y, s.b.x, s.b.y]
            for (g, w) in zip(got, want) {
                XCTAssertLessThan(abs(g - w) / max(abs(w), 1), 1e-6, "\(eye) \(u) \(v): \(got)")
            }
        }
    }

    func testBlueSpreadsFurthestFromTheLensCentre() {
        let s = Psvr2Lens.sample(Self.fallback, .left, u: 0.95, v: 0.5)
        let centre: Float = 0.660_378_8
        XCTAssertTrue(0 < s.r.x - centre && s.r.x < s.g.x && s.g.x < s.b.x, "\(s)")
    }

    func testTheMeshSamplesTheModelAtItsGridPoints() {
        let m = Psvr2Lens.mesh(Self.measured, .right, cols: 4, rows: 2)
        XCTAssertEqual(m.vertices.count, 15)
        XCTAssertEqual(m.indices.count, 48)
        XCTAssertEqual(m.vertices[0].position, SIMD2(0, 0))
        XCTAssertEqual(m.vertices[14].position, SIMD2(1, 1))
        XCTAssertEqual(m.vertices[7].sample, Psvr2Lens.sample(Self.measured, .right, u: 0.5, v: 0.5))
        XCTAssertEqual(Array(m.indices.prefix(6)), [0, 5, 1, 1, 5, 6])
        XCTAssertTrue(m.indices.allSatisfy { $0 < 15 })
        XCTAssertEqual(MemoryLayout<Psvr2Lens.Vertex>.stride, 32, "four float2, as the shader reads")
    }

    func testProjectionIsOpenVRsRawTangents() {
        let o = Psvr2Optics(distortion: Psvr2Distortion(params: Self.fallback, version: 4), ipdMM: 64)
        let l = o.projection(.left), r = o.projection(.right)
        XCTAssertEqual(l.x, -tan(61.5 * .pi / 180), accuracy: 1e-5, "outward on the left")
        XCTAssertEqual(l.y, tan(43.5 * .pi / 180), accuracy: 1e-5)
        XCTAssertEqual(l.z, -tan(53 * .pi / 180), accuracy: 1e-5, "top is negative, y down")
        XCTAssertEqual(l.w, tan(53 * .pi / 180), accuracy: 1e-5)
        XCTAssertEqual(r, SIMD4(-l.y, -l.x, l.z, l.w), "the right eye mirrors the left")
    }

    func testTheHeadsetCarriesTheDialAsEyeOffsets() {
        let d = Psvr2Distortion(params: Self.measured, version: 4)
        let h = Psvr2Optics(distortion: d, ipdMM: 64).headset(refreshMilliHz: [90_000, 120_000])
        XCTAssertEqual(h.leftEyeOffset, SIMD3(-0.032, 0, 0))
        XCTAssertEqual(h.rightEyeOffset, SIMD3(0.032, 0, 0))
        XCTAssertEqual(h.refreshMilliHz, [90_000, 120_000])
        XCTAssertEqual(h.leftProjection, Psvr2Optics(distortion: d, ipdMM: 64).projection(.left))
        XCTAssertEqual(Psvr2Optics(distortion: d, ipdMM: 0).ipdMM, 59, "an unread dial is its nearest end")
    }
}
#endif
