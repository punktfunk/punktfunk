// The PS VR2 lens model against Monado's own outputs, the meshes built from it, and the optics a
// VR connect describes.

#if os(macOS)
import simd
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

    /// A square grid over an eye's half of the panel that samples the lens model.
    private static func square(_ eye: Psvr2Lens.Eye, cols: Int, rows: Int) -> Psvr2Lens.Mesh {
        Psvr2Lens.grid(cols: cols, rows: rows) { Psvr2Lens.sample(measured, eye, u: $0, v: $1) }
    }

    func testTheGridSamplesTheModelAtItsPoints() {
        let m = Self.square(.right, cols: 4, rows: 2)
        XCTAssertEqual(m.vertices.count, 15)
        XCTAssertEqual(m.indices.count, 48)
        XCTAssertEqual(m.vertices[0].position, SIMD2(0, 0))
        XCTAssertEqual(m.vertices[14].position, SIMD2(1, 1))
        XCTAssertEqual(m.vertices[7].sample, Psvr2Lens.sample(Self.measured, .right, u: 0.5, v: 0.5))
        XCTAssertEqual(Array(m.indices.prefix(6)), [0, 5, 1, 1, 5, 6])
        XCTAssertTrue(m.indices.allSatisfy { $0 < 15 })
        XCTAssertEqual(MemoryLayout<Psvr2Lens.Vertex>.stride, 32, "four float2, as the shader reads")
    }

    /// By how many panel pixels `mesh` puts a colour beside where the lens model has it, at most, over the
    /// pixels that colour lights: the GPU draws straight between a mesh's points. Every seventh pixel along
    /// x and y counts, and each must lie under the mesh.
    private static func off(_ mesh: Psvr2Lens.Mesh, _ eye: Psvr2Lens.Eye) -> Float {
        let size = SIMD2<Float>(2000, 2040), step: Float = 7
        func colours(_ s: Psvr2Lens.Sample) -> [SIMD2<Float>] { [s.r, s.g, s.b] }
        func model(_ x: Float, _ y: Float) -> [SIMD2<Float>] { colours(Psvr2Lens.sample(measured, eye, u: x / size.x, v: y / size.y)) }
        var worst: Float = 0, under = Set<SIMD2<Float>>()
        for t in stride(from: 0, to: mesh.indices.count, by: 3) {
            let v = mesh.indices[t..<(t + 3)].map { mesh.vertices[Int($0)] }, p = v.map { $0.position * size }
            let low = simd_max(simd_min(p[0], simd_min(p[1], p[2])), .zero), high = simd_min(simd_max(p[0], simd_max(p[1], p[2])), size)
            let first = ((low - 0.5) / step).rounded(.up) * step + 0.5, sides = simd_float2x2(p[1] - p[0], p[2] - p[0])
            guard first.x < high.x, first.y < high.y, sides.determinant != 0 else { continue }
            let within = sides.inverse
            for y in stride(from: first.y, to: high.y, by: step) {
                for x in stride(from: first.x, to: high.x, by: step) {
                    let w = within * (SIMD2(x, y) - p[0])
                    guard min(w.x, w.y, 1 - w.x - w.y) > -1e-4 else { continue }
                    under.insert(SIMD2(x, y))
                    let points = v.map { colours($0.sample) }, want = model(x, y)
                    let (l, r, t, b) = (model(x - 1, y), model(x + 1, y), model(x, y - 1), model(x, y + 1))
                    for c in 0..<3 where want[c].min() >= 0 && want[c].max() <= 1 {
                        let got = points[0][c] + w.x * (points[1][c] - points[0][c]) + w.y * (points[2][c] - points[0][c])
                        let aPixel = simd_float2x2((r[c] - l[c]) / 2, (b[c] - t[c]) / 2)
                        worst = max(worst, simd_length(aPixel.inverse * (got - want[c])))
                    }
                }
            }
        }
        XCTAssertEqual(under.count, 286 * 292)
        return worst
    }

    /// Off by more, the picture swims at the rim as the head turns. A square grid of 64 shows that the
    /// error is measured.
    func testTheMeshBendsAsTheModelDoes() {
        let optics = Psvr2Optics(distortion: Psvr2Distortion(params: Self.measured, version: 4), ipdMM: 64)
        for eye in Psvr2Lens.Eye.allCases {
            let mesh = optics.mesh(eye), aSpoke = Psvr2Optics.rings + 1
            XCTAssertEqual(mesh.vertices.prefix(aSpoke), mesh.vertices.suffix(aSpoke), "the last spoke is the first")
            let round = Self.off(mesh, eye), square = Self.off(Self.square(eye, cols: 64, rows: 64), eye)
            print("vr lens mesh \(eye): off by \(round) panel pixels at most, a square grid of 64 by \(square)")
            XCTAssertLessThan(round, 0.25)
            XCTAssertGreaterThan(square, 4)
        }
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
